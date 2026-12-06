use gpui::{
    Axis, Context, EmptyView, MouseButton, MouseDownEvent, Pixels, component::resize_handle, div,
    prelude::*, px,
};
use serde::{Deserialize, Serialize};

use crate::desktop::{PreviewDeck, preferences, wave_colors::Mode, waveform::WaveAxis};

use super::{DeckLayout, Performance, Side, tempo::TempoRange};

const FILE: &str = "workspace.json";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct WorkspaceSettings {
    pub(super) layout: DeckLayout,
    pub(super) axis: WaveAxis,
    pub(super) browse: bool,
    pub(super) details: bool,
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

    fn restore_workspace(&mut self, mut settings: WorkspaceSettings, four_allowed: bool) {
        if !four_allowed {
            settings.layout = DeckLayout::Two;
        }
        self.target = settings.layout.pair()[0];
        self.workspace = settings;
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
        cx: &mut Context<Self>,
    ) {
        if let Some(last_y) = &mut self.resizing_performance
            && *last_y != divider_y
        {
            *last_y = divider_y;
            let height =
                (divider_y - px(44.0)).clamp(px(112.0), (viewport - px(224.0)).max(px(112.0)));
            self.performance.workspace.panel_height = Some(f32::from(height));
            cx.notify();
        }
    }

    pub(in crate::desktop) fn finish_performance_resize(&mut self) {
        if self.resizing_performance.take().is_some() {
            self.save_performance_workspace();
        }
    }

    pub(in crate::desktop) fn performance_divider(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let handle = resize_handle::<(), EmptyView>("performance-library-divider", Axis::Vertical)
            .tooltip(crate::desktop::style::control_hint(
                "Resize Performance. Double-click to reset.",
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|deck, event: &MouseDownEvent, _, cx| {
                    if event.click_count == 2 {
                        deck.performance.workspace.panel_height = None;
                        deck.resizing_performance = None;
                        deck.save_performance_workspace();
                        cx.notify();
                    } else {
                        deck.resizing_performance = Some(event.position.y);
                    }
                }),
            );
        div()
            .h_2()
            .flex_none()
            .relative()
            .overflow_hidden()
            .child(div().absolute().top_1().left_0().w_full().child(handle))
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
        self.performance.workspace_error =
            preferences::write(&self.library.path, FILE, &self.performance.workspace)
                .err()
                .map(|error| format!("Could not save workspace: {error}"));
    }

    pub(super) fn workspace_panel_buttons(
        &self,
        cx: &Context<Self>,
    ) -> [gpui::component::menu::PopupMenuItem; 3] {
        type Visibility = fn(&mut WorkspaceSettings) -> &mut bool;
        let panels: [(&str, Visibility); 3] = [
            ("Show mixer", |layout| &mut layout.mixer),
            ("Show waveforms", |layout| &mut layout.waveforms),
            ("Show recording panel", |layout| &mut layout.recording),
        ];
        let mut workspace = self.performance.workspace;
        panels.map(|(label, toggle)| {
            Self::menu_item(
                label,
                move |deck, _, _| {
                    deck.finish_wave();
                    let visible = toggle(&mut deck.performance.workspace);
                    *visible = !*visible;
                    deck.save_performance_workspace();
                },
                cx,
            )
            .checked(*toggle(&mut workspace))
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
        original.workspace.axis = WaveAxis::Vertical;
        original.workspace.mixer = false;
        preferences::write(&path, FILE, &original.workspace).unwrap();

        let settings: WorkspaceSettings = preferences::read(&path, FILE).unwrap();
        let mut restored = Performance::default();
        restored.restore_workspace(settings, true);
        assert_eq!(restored.shown_decks(), [Side::C, Side::D]);
        assert!(restored.workspace.axis == WaveAxis::Vertical);
        assert!(!restored.workspace.mixer);
        restored.restore_workspace(settings, false);
        assert_eq!(restored.available_decks(), &[Side::A, Side::B]);
    }
}
