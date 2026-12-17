use super::*;
use std::ops::Range;

pub(super) fn cursor(name: &str) -> CursorStyle {
    match name {
        "Crosshair" => CursorStyle::Crosshair,
        "PointingHand" => CursorStyle::PointingHand,
        "IBeam" => CursorStyle::IBeam,
        "IBeamCursorForVerticalLayout" => CursorStyle::IBeamCursorForVerticalLayout,
        "ResizeRight" => CursorStyle::ResizeRight,
        "ResizeLeft" => CursorStyle::ResizeLeft,
        "ResizeUp" => CursorStyle::ResizeUp,
        "ResizeDown" => CursorStyle::ResizeDown,
        "ResizeUpDown" => CursorStyle::ResizeUpDown,
        "ResizeLeftRight" => CursorStyle::ResizeLeftRight,
        "ResizeUpRightDownLeft" => CursorStyle::ResizeUpRightDownLeft,
        "ResizeUpLeftDownRight" => CursorStyle::ResizeUpLeftDownRight,
        "ResizeColumn" => CursorStyle::ResizeColumn,
        "ResizeRow" => CursorStyle::ResizeRow,
        "OpenHand" => CursorStyle::OpenHand,
        "ClosedHand" => CursorStyle::ClosedHand,
        "OperationNotAllowed" => CursorStyle::OperationNotAllowed,
        "DragCopy" => CursorStyle::DragCopy,
        "DragLink" => CursorStyle::DragLink,
        "ContextualMenu" => CursorStyle::ContextualMenu,
        _ => CursorStyle::Arrow,
    }
}

// cef_event_flags_t and Windows virtual key codes are portable CEF ABI.
fn flags(m: Modifiers, button: Option<MouseButton>) -> u32 {
    ((m.shift as u32) * 2)
        | ((m.control as u32) * 4)
        | ((m.alt as u32) * 8)
        | ((m.platform as u32) * 128)
        | match button {
            Some(MouseButton::Left) => 16,
            Some(MouseButton::Middle) => 32,
            Some(MouseButton::Right) => 64,
            _ => 0,
        }
}
fn vk(key: &str) -> u32 {
    match key {
        "backspace" => 8,
        "tab" => 9,
        "enter" => 13,
        "escape" => 27,
        "space" => 32,
        "pageup" => 33,
        "pagedown" => 34,
        "end" => 35,
        "home" => 36,
        "left" => 37,
        "up" => 38,
        "right" => 39,
        "down" => 40,
        "insert" => 45,
        "delete" => 46,
        ";" => 186,
        "=" => 187,
        "," => 188,
        "-" => 189,
        "." => 190,
        "/" => 191,
        "`" => 192,
        "[" => 219,
        "\\" => 220,
        "]" => 221,
        "'" => 222,
        _ if key.len() == 1 => key.as_bytes()[0].to_ascii_uppercase() as u32,
        _ => key
            .strip_prefix('f')
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|n| (1..=24).contains(n))
            .map_or(0, |n| 111 + n),
    }
}
fn refresh_hz(interval: Option<std::time::Duration>) -> u32 {
    interval.filter(|d| !d.is_zero()).map_or(60, |d| {
        (1.0 / d.as_secs_f64()).round().clamp(1.0, 360.0) as u32
    })
}

impl Page {
    fn key(&self, key: &Keystroke, down: bool) {
        let m = key.modifiers;
        if (m.control || m.platform) && !m.alt && !m.shift {
            let command = match key.key.as_str() {
                "c" => "copy",
                "a" => "selectAll",
                "x" => "cut",
                "v" => "paste",
                _ => "",
            };
            if !command.is_empty() {
                if down {
                    self.send(json!([command]));
                }
                return;
            }
        }
        let text = match key.key.as_str() {
            _ if m.platform || (m.control && !m.alt) || !self.marked.is_empty() => "",
            "enter" => "\r",
            "space" => " ",
            "tab" => "\t",
            _ => key.key_char.as_deref().unwrap_or_default(),
        };
        self.send(json!(["key", down, vk(&key.key), flags(m, None), text]));
    }
    fn pointer(
        &mut self,
        op: &str,
        pos: Point<Pixels>,
        mods: Modifiers,
        button: Option<MouseButton>,
        args: (i32, i32),
    ) {
        self.mouse = pos - self.bounds.origin;
        self.send(json!([
            "mouse",
            op,
            f32::from(self.mouse.x) as i32,
            f32::from(self.mouse.y) as i32,
            flags(mods, button),
            args.0,
            args.1
        ]));
    }
    pub(super) fn interactive(&mut self, panel: Div, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let focus = self.focus.clone();
        let mut panel = panel
            .on_paint(move |bounds, w, cx| {
                w.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
                entity.update(cx, |s, cx| {
                    s.bounds = bounds;
                    let refresh = refresh_hz(w.refresh_interval(cx));
                    if s.refresh != refresh || s.size.is_none() {
                        s.refresh = refresh;
                        s.send(json!(["refresh", refresh]));
                    }
                    let size = (
                        f32::from(bounds.size.width).round() as i32,
                        f32::from(bounds.size.height).round() as i32,
                        w.scale_factor(),
                    );
                    if bounds.intersect(&w.content_mask().bounds).is_empty() {
                        if s.size.take().is_some() {
                            s.send(json!(["hide"]));
                        }
                    } else if s.size != Some(size) {
                        s.size = Some(size);
                        s.send(json!(["size", size.0, size.1, size.2]));
                    }
                });
            })
            .id("browser")
            .cursor(self.cursor)
            .track_focus(&self.focus)
            .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(|s, over: &bool, _, _| {
                s.send(json!(["hover", over]));
            }))
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
                s.key(&e.keystroke, true);
                cx.stop_propagation()
            }))
            .on_key_up(cx.listener(|s, e: &KeyUpEvent, _, cx| {
                s.key(&e.keystroke, false);
                cx.stop_propagation()
            }))
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, _| {
                if s.menu.is_none() {
                    s.pointer("move", e.position, e.modifiers, e.pressed_button, (0, 0));
                }
            }))
            .on_scroll(cx.listener(|s, e: &ScrollEvent, _, cx| {
                let d = e.delta.pixel_delta(px(32.));
                s.pointer(
                    "wheel",
                    e.position,
                    e.modifiers,
                    None,
                    (f32::from(d.x).round() as i32, f32::from(d.y).round() as i32),
                );
                cx.stop_propagation();
            }));
        for (button, index) in [
            (MouseButton::Left, 0),
            (MouseButton::Middle, 1),
            (MouseButton::Right, 2),
        ] {
            panel = panel
                .on_mouse_down(
                    button,
                    cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                        w.focus(&s.focus, cx);
                        if s.menu.take().is_some() {
                            cx.notify()
                        } else {
                            s.pointer(
                                "down",
                                e.position,
                                e.modifiers,
                                Some(button),
                                (index, e.click_count as i32),
                            );
                        }
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_up(
                    button,
                    cx.listener(move |s, e: &MouseUpEvent, _, cx| {
                        s.pointer(
                            "up",
                            e.position,
                            e.modifiers,
                            None,
                            (index, e.click_count as i32),
                        );
                        cx.stop_propagation();
                    }),
                );
        }
        if let Some((pos, link)) = &self.menu {
            let url = address(link).or_else(|_| address(&self.nav.url)).ok();
            let mut menu = div()
                .absolute()
                .occlude()
                .bg(rgb(0x252830))
                .text_color(white())
                .w(px(220.))
                .p_1()
                .left(pos.x.min(self.bounds.size.width - px(220.)).max(px(0.)))
                .top(pos.y.min(self.bounds.size.height - px(150.)).max(px(0.)));
            for (label, op) in [
                ("Copy", "copy"),
                ("Paste", "paste"),
                ("Copy link", "link"),
                ("Open in system browser", "external"),
            ] {
                if op == "link" && address(link).is_err() {
                    continue;
                }
                let url = url.clone();
                menu = menu.child(
                    div()
                        .id(label)
                        .p_1()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0x435275)))
                        .child(label)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, _, _, cx| {
                                match op {
                                    "link" => {
                                        if let Some(url) = url.clone() {
                                            cx.write_to_clipboard(ClipboardItem::new_string(url))
                                        }
                                    }
                                    "external" => {
                                        if let Some(url) = url.as_ref() {
                                            cx.open_url(url)
                                        }
                                    }
                                    _ => s.send(json!([op])),
                                }
                                s.menu = None;
                                cx.stop_propagation();
                                cx.notify()
                            }),
                        ),
                );
            }
            panel = panel.child(menu);
        }
        panel
    }
}

// The browser owns the document and selection. Only expose the current
// composition to the platform input method, never page or password text.
impl EntityInputHandler for Page {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        String::from_utf16(self.marked.encode_utf16().collect::<Vec<_>>().get(r)?).ok()
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let n = self.marked.encode_utf16().count();
        Some(UTF16Selection {
            range: n..n,
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.marked.is_empty()).then(|| 0..self.marked.encode_utf16().count())
    }
    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked.clear();
        self.send(json!(["unmark"]));
    }
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.marked.clear();
        self.send(json!(["commit", text]));
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.marked = text.into();
        self.send(json!(["preedit", text]));
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(Bounds::new(
            bounds.origin + self.mouse,
            size(px(1.), px(18.)),
        ))
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::refresh_hz;
    use std::time::Duration;

    #[test]
    fn handles_fractional_high_and_unknown_refresh() {
        for (us, expected) in [(16_683, 60), (8_333, 120), (6_944, 144), (0, 60)] {
            assert_eq!(refresh_hz(Some(Duration::from_micros(us))), expected);
        }
        assert_eq!(refresh_hz(None), 60);
    }
}
