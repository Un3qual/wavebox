use gpui::{Context, MouseButton, Pixels, div, prelude::*, px, rgb};
use serde::{Deserialize, Serialize};

use crate::desktop::{
    PreviewDeck, SELECTED, header_button, preferences, wave_colors::Mode, waveform::WaveAxis,
};

use super::{DeckLayout, Performance, Side, tempo::TempoRange};

const FILE: &str = "workspace.json";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct WorkspaceSettings {
    layout: DeckLayout,
    axis: WaveAxis,
    browse: bool,
    details: bool,
    color: Mode,
    pub(super) tempo_ranges: [TempoRange; Side::ALL.len()],
    pub(super) mixer: bool,
    pub(super) waveforms: bool,
    pub(in crate::desktop) recording: bool,
    panel_height: Option<f32>,
}

impl Default for WorkspaceSettings {
    fn default() -> Self {
        Self {
            layout: DeckLayout::default(),
            axis: WaveAxis::default(),
            browse: false,
            details: false,
            color: Mode::default(),
            tempo_ranges: [TempoRange::default(); Side::ALL.len()],
            mixer: true,
            waveforms: true,
            recording: true,
            panel_height: None,
        }
    }
}

impl Performance {
    pub(in crate::desktop) fn wave_color_mode(&self) -> Mode {
        self.workspace.color
    }
    pub(in crate::desktop) fn show_recording_panel(&self) -> bool {
        self.workspace.recording
    }

    fn restore_workspace(&mut self, settings: WorkspaceSettings, four_allowed: bool) {
        self.layout = if four_allowed {
            settings.layout
        } else {
            DeckLayout::Two
        };
        self.target = self.layout.pair()[0];
        self.wave_axis = settings.axis;
        self.browse_view = settings.browse;
        self.all_deck_controls = settings.details;
        self.workspace = settings;
    }

    fn workspace_settings(&self) -> WorkspaceSettings {
        WorkspaceSettings {
            layout: self
                .dual_player_return
                .map_or(self.layout, |(layout, _)| layout),
            axis: self.wave_axis,
            browse: self.browse_view,
            details: self.all_deck_controls,
            ..self.workspace
        }
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn performance_height_limit(&self, viewport: Pixels) -> Pixels {
        let maximum = (viewport - px(224.0)).max(px(112.0));
        self.performance
            .workspace
            .panel_height
            .filter(|height| height.is_finite())
            .map_or(maximum, |height| px(height).clamp(px(112.0), maximum))
    }

    pub(in crate::desktop) fn resize_performance_panel(
        &mut self,
        divider_y: Pixels,
        viewport: Pixels,
    ) {
        let height = (divider_y - px(44.0)).clamp(px(112.0), (viewport - px(224.0)).max(px(112.0)));
        self.performance.workspace.panel_height = Some(f32::from(height));
    }

    pub(in crate::desktop) fn finish_performance_resize(&mut self) {
        if std::mem::take(&mut self.resizing_performance) {
            self.save_performance_workspace();
        }
    }

    pub(in crate::desktop) fn performance_divider(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("performance-library-divider")
            .h_2()
            .flex_none()
            .flex()
            .justify_center()
            .items_center()
            .cursor(gpui::CursorStyle::ResizeUpDown)
            .hover(|surface| surface.bg(rgb(SELECTED)))
            .child(div().w_8().h(px(1.0)).bg(rgb(crate::desktop::MUTED)))
            .tooltip(|_, cx| {
                cx.new(|_| {
                    crate::desktop::style::ControlHint("Resize Performance. Double-click to reset.")
                })
                .into()
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|deck, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        deck.performance.workspace.panel_height = None;
                        deck.resizing_performance = false;
                        deck.save_performance_workspace();
                    } else {
                        deck.resizing_performance = true;
                    }
                    cx.notify();
                }),
            )
    }

    pub(in crate::desktop) fn toggle_workspace_mixer(&mut self, cx: &mut Context<Self>) {
        self.performance.workspace.mixer = !self.performance.workspace.mixer;
        self.save_performance_workspace();
        cx.notify();
    }

    pub(in crate::desktop) fn toggle_workspace_waveforms(&mut self, cx: &mut Context<Self>) {
        self.finish_wave();
        self.performance.workspace.waveforms = !self.performance.workspace.waveforms;
        self.save_performance_workspace();
        cx.notify();
    }

    pub(in crate::desktop) fn set_wave_color_mode(&mut self, mode: Mode) {
        self.performance.workspace.color = mode;
        self.save_performance_workspace();
    }
    pub(in crate::desktop) fn restore_performance_workspace(&mut self) {
        match preferences::read(&self.library.path, FILE) {
            Ok(settings) => self.performance.restore_workspace(
                settings,
                self.output.route() != super::OutputRoute::ExternalTwo,
            ),
            Err(error) => {
                self.performance.workspace_error =
                    Some(format!("Could not read workspace: {error}"))
            }
        }
    }

    pub(super) fn save_performance_workspace(&mut self) {
        self.performance.workspace_error = preferences::write(
            &self.library.path,
            FILE,
            &self.performance.workspace_settings(),
        )
        .err()
        .map(|error| format!("Could not save workspace: {error}"));
    }

    pub(super) fn workspace_panel_buttons(
        &self,
        cx: &mut Context<Self>,
    ) -> [gpui::Stateful<gpui::Div>; 3] {
        type Visibility = fn(&mut WorkspaceSettings) -> &mut bool;
        let panels: [(&str, &str, bool, Visibility); 3] = [
            (
                "show-mixer",
                "Mixer",
                self.performance.workspace.mixer,
                |layout| &mut layout.mixer,
            ),
            (
                "show-waveforms",
                "Waveforms",
                self.performance.workspace.waveforms,
                |layout| &mut layout.waveforms,
            ),
            (
                "show-recording",
                "Recording",
                self.performance.workspace.recording,
                |layout| &mut layout.recording,
            ),
        ];
        panels.map(|(id, label, visible, toggle)| {
            header_button(id, label)
                .h_6()
                .text_xs()
                .when(visible, |button| button.bg(rgb(SELECTED)))
                .on_click(cx.listener(move |deck, _, _, cx| {
                    deck.finish_wave();
                    let visible = toggle(&mut deck.performance.workspace);
                    *visible = !*visible;
                    deck.save_performance_workspace();
                    cx.notify();
                }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::performance::Side;

    #[test]
    fn workspace_restores_saved_panels_and_respects_two_channel_output() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("catalog.sqlite");
        std::fs::File::create(&path).unwrap();
        let mut original = Performance::default();
        original.set_four_decks(true);
        original.select_deck(Side::D);
        original.wave_axis = WaveAxis::Vertical;
        original.workspace.mixer = false;
        preferences::write(&path, FILE, &original.workspace_settings()).unwrap();

        let settings: WorkspaceSettings = preferences::read(&path, FILE).unwrap();
        let mut restored = Performance::default();
        restored.restore_workspace(settings, true);
        assert_eq!(restored.shown_decks(), [Side::C, Side::D]);
        assert!(restored.wave_axis == WaveAxis::Vertical);
        assert!(!restored.workspace.mixer);
        restored.restore_workspace(settings, false);
        assert_eq!(restored.mixer_decks(), &[Side::A, Side::B]);
    }
}
