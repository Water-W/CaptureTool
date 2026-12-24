#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    pub fn detect() -> Self {
        if let Ok(val) = std::env::var("CAPTURETOOL_LANG") {
            let lower = val.to_ascii_lowercase();
            if lower.starts_with("en") {
                return Self::En;
            }
            if lower.starts_with("zh") {
                return Self::Zh;
            }
        }
        #[cfg(windows)]
        {
            let lang_id = unsafe { ::windows::Win32::Globalization::GetUserDefaultUILanguage() };
            // Primary language ID 0x04 is LANG_CHINESE (Simplified & Traditional).
            if (lang_id & 0x03FF) == 0x04 {
                return Self::Zh;
            }
        }
        Self::En
    }

    pub const fn ui_font(self) -> &'static str {
        match self {
            Self::Zh => "Microsoft YaHei UI",
            Self::En => "Segoe UI",
        }
    }

    pub const fn locale(self) -> &'static str {
        match self {
            Self::Zh => "zh-cn",
            Self::En => "en-us",
        }
    }

    pub const fn tool_rect(self) -> &'static str {
        match self { Self::Zh => "矩形", Self::En => "Rect" }
    }

    pub const fn tool_ellipse(self) -> &'static str {
        match self { Self::Zh => "椭圆", Self::En => "Oval" }
    }

    pub const fn tool_arrow(self) -> &'static str {
        match self { Self::Zh => "箭头", Self::En => "Arrow" }
    }

    pub const fn tool_brush(self) -> &'static str {
        match self { Self::Zh => "画笔", Self::En => "Brush" }
    }

    pub const fn tool_highlighter(self) -> &'static str {
        match self { Self::Zh => "荧光", Self::En => "Mark" }
    }

    pub const fn tool_step(self) -> &'static str {
        match self { Self::Zh => "序号", Self::En => "Step" }
    }

    pub const fn tool_mosaic(self) -> &'static str {
        match self { Self::Zh => "打码", Self::En => "Mosaic" }
    }

    pub const fn tool_text(self) -> &'static str {
        match self { Self::Zh => "文字", Self::En => "Text" }
    }

    pub const fn undo(self) -> &'static str {
        match self { Self::Zh => "撤销", Self::En => "Undo" }
    }

    pub const fn redo(self) -> &'static str {
        match self { Self::Zh => "重做", Self::En => "Redo" }
    }

    pub const fn pin(self) -> &'static str {
        match self { Self::Zh => "贴图", Self::En => "Pin" }
    }

    pub const fn ocr(self) -> &'static str {
        match self { Self::Zh => "识字", Self::En => "OCR" }
    }

    pub const fn record(self) -> &'static str {
        match self { Self::Zh => "录屏", Self::En => "Rec" }
    }

    pub const fn tutorial(self) -> &'static str {
        match self { Self::Zh => "教程", Self::En => "Guide" }
    }

    pub const fn long_capture(self) -> &'static str {
        match self { Self::Zh => "长截图", Self::En => "Long" }
    }

    pub const fn scroll_auto(self) -> &'static str {
        match self { Self::Zh => "自动", Self::En => "Auto" }
    }

    pub const fn scroll_manual(self) -> &'static str {
        match self { Self::Zh => "手动", Self::En => "Manual" }
    }

    pub const fn scroll_done(self) -> &'static str {
        match self { Self::Zh => "完成", Self::En => "Done" }
    }

    pub const fn scroll_bottom(self) -> &'static str {
        match self { Self::Zh => "到底", Self::En => "End" }
    }

    pub const fn rec_pause(self) -> &'static str {
        match self { Self::Zh => "暂停", Self::En => "Pause" }
    }

    pub const fn rec_resume(self) -> &'static str {
        match self { Self::Zh => "继续", Self::En => "Resume" }
    }

    pub const fn rec_stop(self) -> &'static str {
        match self { Self::Zh => "停止", Self::En => "Stop" }
    }

    pub const fn rec_cancel(self) -> &'static str {
        match self { Self::Zh => "取消", Self::En => "Cancel" }
    }

    pub const fn copy(self) -> &'static str {
        match self { Self::Zh => "复制", Self::En => "Copy" }
    }

    pub const fn save(self) -> &'static str {
        match self { Self::Zh => "保存", Self::En => "Save" }
    }

    pub const fn cancel(self) -> &'static str {
        match self { Self::Zh => "取消", Self::En => "Esc" }
    }

    pub const fn lasso_hint(self) -> &'static str {
        match self {
            Self::Zh => "智能圈选 · 松开右键自动对齐边框",
            Self::En => "Smart Lasso · Release right button to snap",
        }
    }

    pub const fn cycle_hint(self) -> &'static str {
        match self {
            Self::Zh => "滚轮切换对齐范围",
            Self::En => "Scroll to cycle snap",
        }
    }

    pub const fn shift_snap_hint(self) -> &'static str {
        match self {
            Self::Zh => "按住 Shift 吸附边缘",
            Self::En => "Hold Shift to snap",
        }
    }

    pub const fn shift_snapping(self) -> &'static str {
        match self {
            Self::Zh => "边缘吸附中",
            Self::En => "Edge Snap",
        }
    }

    pub const fn color_copied(self) -> &'static str {
        match self {
            Self::Zh => "已复制",
            Self::En => "Copied",
        }
    }

    pub const fn tut_comic(self) -> &'static str {
        match self { Self::Zh => "连环画", Self::En => "Comic" }
    }

    pub const fn tut_video(self) -> &'static str {
        match self { Self::Zh => "视频", Self::En => "Video" }
    }

    pub const fn tut_start(self) -> &'static str {
        match self { Self::Zh => "开始", Self::En => "Start" }
    }

    pub const fn tut_finish(self) -> &'static str {
        match self { Self::Zh => "生成", Self::En => "Finish" }
    }

    pub const fn pin_copy(self) -> &'static str {
        match self { Self::Zh => "复制图片 (Ctrl+C)", Self::En => "Copy Image (Ctrl+C)" }
    }

    pub const fn pin_save(self) -> &'static str {
        match self { Self::Zh => "保存 PNG (Ctrl+S)", Self::En => "Save PNG (Ctrl+S)" }
    }

    pub const fn pin_reset_size(self) -> &'static str {
        match self { Self::Zh => "重置尺寸 (100%)", Self::En => "Reset Size (100%)" }
    }

    pub const fn pin_reset_opacity(self) -> &'static str {
        match self { Self::Zh => "重置透明度 (100%)", Self::En => "Reset Opacity (100%)" }
    }

    pub const fn pin_close(self) -> &'static str {
        match self { Self::Zh => "关闭贴图 (Esc)", Self::En => "Close (Esc)" }
    }
}
