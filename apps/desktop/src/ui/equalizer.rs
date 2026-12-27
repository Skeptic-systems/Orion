//! The equalizer's sliders, in the main window and in the settings.

use crate::equalizer::{
    self, BANDS, CUSTOM_PRESET, EQUALIZER, MAX_GAIN_DB, MAX_PREAMP_DB, PRESETS,
};
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::theme::{Surfaces, white};
use crate::ui::widgets::{Face, Slider, button, checkbox, native_slider, tip};
use gpui::prelude::*;
use gpui::{Div, Hsla, div, px};

fn label(frequency: f32) -> String {
    if frequency >= 1000. {
        format!("{}k", frequency / 1000.)
    } else {
        frequency.to_string()
    }
}

/// `card` is what the boxes in it stand on.
pub fn equalizer(on: &Surfaces, card: Hsla) -> Div {
    let state = EQUALIZER.get();
    let (text, muted, accent) = (on.text, on.muted, on.accent);
    let active = state.enabled;
    let (track, fill, rim) = native_slider(accent, !active);
    let colors = (track, fill, fill);
    let small = || div().face(12., 400).line_height(px(16.)).text_color(muted);
    let signed = |value: f32| format!("{}{value:.0}", if value > 0. { "+" } else { "" });

    let head = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(
            div()
                .min_w_0()
                .child(div().face(16., 500).child("Equalizer"))
                .child(small().child("Ten bands over YouTube, SoundCloud and Jellyfin.")),
        )
        .child(
            button("equalizer-on", text)
                .gap(px(8.))
                .text_size(px(14.))
                .on_click(move |_, _, _| equalizer::set_enabled(!active))
                .child(checkbox(active))
                .child(if active { "On" } else { "Off" }),
        );
    let info = small()
        .flex()
        .items_start()
        .gap(px(8.))
        .p(px(12.))
        .rounded(px(8.))
        .bg(card)
        .child(
            div()
                .mt(px(2.))
                .child(icon(Icon::Info, 16., Weight::Regular)),
        )
        .child(div().flex_1().min_w_0().child(
            "Spotify is not affected: its player decodes protected audio in a sandbox that no \
             equalizer in the app can reach.",
        ));
    let pill = |id: &'static str, name: &'static str, chosen: bool| {
        button(id, text)
            .px(px(12.))
            .py(px(6.))
            .rounded_full()
            .border_1()
            .border_color(if chosen { accent } else { white(0.12) })
            .text_color(if chosen { accent } else { text })
            .face(12., 400)
            .line_height(px(16.))
            .child(name)
    };
    let presets = PRESETS.iter().map(|preset| {
        pill(preset.id, preset.label, state.preset == preset.id).map(|pill| match active {
            true => pill.on_click(|_, _, _| equalizer::set_preset(preset.id)),
            false => pill.opacity(0.4).cursor_not_allowed(),
        })
    });
    let custom = (state.preset == CUSTOM_PRESET)
        .then(|| pill(CUSTOM_PRESET, "Custom", true).cursor_default());
    let bands = BANDS.iter().enumerate().map(|(band, frequency)| {
        let gain = state.bands[band];
        let mark = |tone| div().face(10., 400).text_color(tone);
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .child(mark(text).child(signed(gain)))
            .child(
                div().h(px(116.)).child(
                    Slider::new(
                        format!("band-{band}"),
                        gain,
                        (-MAX_GAIN_DB, MAX_GAIN_DB),
                        colors,
                        move |gain, _, _, _| equalizer::set_band(band, gain),
                    )
                    .rim(rim)
                    .upright()
                    .disabled(!active),
                ),
            )
            .child(mark(muted).child(label(*frequency)))
    });
    let preamp = div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(small().w(px(64.)).flex_none().child("Preamp"))
        .child(
            div().flex_1().child(
                Slider::new(
                    "preamp",
                    state.preamp,
                    (-MAX_PREAMP_DB, MAX_PREAMP_DB),
                    colors,
                    |db, _, _, _| equalizer::set_preamp(db),
                )
                .rim(rim)
                .solid()
                .disabled(!active),
            ),
        )
        .child(
            div()
                .w(px(48.))
                .flex_none()
                .text_right()
                .face(12., 400)
                .child(format!("{} dB", signed(state.preamp))),
        )
        .child(
            button("equalizer-reset", text)
                .p(px(8.))
                .rounded(px(8.))
                .tooltip(tip("Reset to flat"))
                .map(|reset| match active {
                    true => reset
                        .hover(|reset| reset.bg(white(0.1)))
                        .on_click(|_, _, _| equalizer::reset()),
                    false => reset.opacity(0.4).cursor_not_allowed(),
                })
                .child(icon(Icon::ArrowCounterClockwise, 16., Weight::Regular)),
        );
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .text_color(text)
        .child(head)
        .child(info)
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .children(presets)
                .children(custom),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .gap(px(4.))
                .px(px(8.))
                .py(px(12.))
                .rounded(px(12.))
                .bg(card)
                .children(bands),
        )
        .child(preamp)
        .child(small().child(
            "Boosting bands can clip loud tracks. The presets lower the preamp to make room; if \
             your own curve distorts, pull the preamp down a few decibels.",
        ))
}
