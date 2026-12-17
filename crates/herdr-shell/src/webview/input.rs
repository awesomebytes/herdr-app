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

// CEF accepts integer wheel deltas, but an individual trackpad sample can
// be smaller than one pixel. Keep the rounding error on each axis per view.
#[derive(Default)]
pub(super) struct Wheel {
    remainder: Point<f32>,
}

impl Wheel {
    fn delta(&mut self, delta: ScrollDelta, source: ScrollSource) -> (i32, i32, bool) {
        let (distance, precise) = match delta {
            ScrollDelta::Pixels(pixels) => {
                // Wayland GPUI scales wl_pointer.axis by 3. Chromium uses
                // 120 pixels per 10 axis units. Touchscreen pans are 1:1.
                let factor = if cfg!(target_os = "linux") && source == ScrollSource::Pointer {
                    4.0
                } else {
                    1.0
                };
                (pixels.map(|v| f32::from(v) * factor), true)
            }
            ScrollDelta::Lines(lines) => {
                // Both XI2 valuators and Wayland value120 report fractions
                // of GPUI's three lines per notch. Leave whole notches to
                // Chromium's smooth wheel animator.
                let fractional = |v: f32| (v - (v / 3.).round() * 3.).abs() > 0.0001;
                (lines * 40., fractional(lines.x) || fractional(lines.y))
            }
        };
        if !precise {
            self.remainder = Point::default();
        }
        let total = distance + self.remainder;
        let rounded = total.map(f32::round);
        self.remainder = total - rounded;
        (rounded.x as i32, rounded.y as i32, precise)
    }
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
                    if !w.visibility().is_visible()
                        || bounds.intersect(&w.content_mask().bounds).is_empty()
                    {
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
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                s.animate(w, cx);
                s.key(&e.keystroke, true);
                cx.stop_propagation()
            }))
            .on_key_up(cx.listener(|s, e: &KeyUpEvent, _, cx| {
                s.key(&e.keystroke, false);
                cx.stop_propagation()
            }))
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, w, cx| {
                if s.menu.is_none() {
                    s.animate(w, cx);
                    s.pointer("move", e.position, e.modifiers, e.pressed_button, (0, 0));
                }
            }))
            .on_scroll(cx.listener(|s, e: &ScrollEvent, w, cx| {
                s.animate(w, cx);
                let (x, y, precise) = s.wheel.delta(e.delta, e.source);
                if x != 0 || y != 0 {
                    s.pointer(
                        if precise { "preciseWheel" } else { "wheel" },
                        e.position,
                        e.modifiers,
                        None,
                        (x, y),
                    );
                }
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
                        s.animate(w, cx);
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
mod tests {
    use super::{ScrollDelta, ScrollSource, Wheel, point, px, refresh_hz};

    #[test]
    fn wheel_preserves_fractions_and_both_axes() {
        let mut wheel = Wheel::default();
        let delta = |x, y| ScrollDelta::Lines(point(x, y));
        let pointer = ScrollSource::Pointer;
        assert_eq!(wheel.delta(delta(0., -3.), pointer), (0, -120, false));
        assert_eq!(wheel.delta(delta(6., 0.), pointer), (240, 0, false));
        assert_eq!(wheel.delta(delta(0.25, -1.5), pointer), (10, -60, true));
        let mut sum = (0, 0);
        for _ in 0..40 {
            let (x, y, precise) = wheel.delta(
                ScrollDelta::Pixels(point(px(-0.125), px(0.25))),
                ScrollSource::Touch,
            );
            assert!(precise);
            sum.0 += x;
            sum.1 += y;
        }
        assert_eq!(sum, (-5, 10));
    }

    use std::time::Duration;

    #[test]
    fn handles_fractional_high_and_unknown_refresh() {
        for (us, expected) in [(16_683, 60), (8_333, 120), (6_944, 144), (0, 60)] {
            assert_eq!(refresh_hz(Some(Duration::from_micros(us))), expected);
        }
        assert_eq!(refresh_hz(None), 60);
    }
}
